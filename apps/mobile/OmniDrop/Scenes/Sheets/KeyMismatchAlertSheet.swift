import SwiftUI

/// Highest-priority non-dismissible security block for `TRUST_KEY_MISMATCH`.
struct KeyMismatchAlertSheet: View {
  @ObservedObject var store: MobileRuntimeStore
  let alert: KeyMismatchAlertData

  @State private var showResetConfirmation = false
  @State private var isUpdating = false

  var body: some View {
    NavigationStack {
      ScrollView {
        VStack(alignment: .leading, spacing: 16) {
          VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 10) {
              Image(systemName: "exclamationmark.shield.fill")
                .font(.title)
                .foregroundStyle(MobileTheme.danger)
              VStack(alignment: .leading, spacing: 2) {
                Text("安全警告：设备身份密钥已变更")
                  .font(.headline)
                  .foregroundStyle(MobileTheme.danger)
                Text(alert.resolvedDisplayName)
                  .font(.subheadline)
                  .foregroundStyle(.primary)
              }
            }

            Text(
              "该设备出示的身份密钥与本地已钉扎的记录不匹配。OmniDrop 已自动中止本次连接，且不会静默回退至其他通道或第三方互通协议。"
            )
            .font(.footnote)
            .foregroundStyle(MobileTheme.ink)
          }
          .padding(16)
          .frame(maxWidth: .infinity, alignment: .leading)
          .background(
            MobileTheme.dangerTint,
            in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusCard)
          )

          fingerprintBlock(
            title: "此前已钉扎指纹",
            fingerprint: alert.pinnedFingerprint,
            accent: MobileTheme.primaryDeep
          )

          fingerprintBlock(
            title: "本次观测到的新指纹",
            fingerprint: alert.observedFingerprint,
            accent: MobileTheme.danger
          )

          Text("如果对方并未重装应用或重置密钥，请保持阻断以防范中间人伪冒攻击。")
            .font(.footnote)
            .foregroundStyle(.secondary)
        }
        .padding(16)
      }
      .background(MobileTheme.pageBackground)
      .navigationTitle("身份安全阻断")
      .navigationBarTitleDisplayMode(.inline)
      .safeAreaInset(edge: .bottom) {
        VStack(spacing: 10) {
          Button {
            store.activeKeyMismatch = nil
          } label: {
            Text("保持阻断并关闭")
              .font(.headline)
              .frame(maxWidth: .infinity)
              .padding(.vertical, 12)
          }
          .buttonStyle(.borderedProminent)
          .tint(MobileTheme.danger)
          .disabled(isUpdating)

          Button(role: .destructive) {
            showResetConfirmation = true
          } label: {
            Text("确认对方已重装并重置密钥钉扎")
              .font(.subheadline.weight(.semibold))
              .frame(maxWidth: .infinity)
              .padding(.vertical, 8)
          }
          .disabled(isUpdating)
        }
        .padding(16)
        .background(.ultraThinMaterial)
      }
      .alert("二次确认重置密钥钉扎", isPresented: $showResetConfirmation) {
        Button("取消", role: .cancel) {}
        Button("确认重置并信任", role: .destructive) {
          Task {
            isUpdating = true
            let ok = await store.setTrustLevel(
              deviceId: alert.deviceId,
              level: .trusted,
              displayName: alert.resolvedDisplayName,
              resetKeyPinning: true,
              expectedPublicKey: alert.observedPublicKey
            )
            isUpdating = false
            if ok {
              store.showToast(title: "已更新该设备的密钥钉扎记录")
            }
          }
        }
      } message: {
        Text("仅在您已线下核实 \(alert.resolvedDisplayName) 确实重装了应用或更换了密钥时，才可重置钉扎记录。")
      }
    }
    .interactiveDismissDisabled(true)
  }

  private func fingerprintBlock(title: String, fingerprint: String, accent: Color) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      Text(title)
        .font(.caption.weight(.semibold))
        .foregroundStyle(accent)
      Text(fingerprint)
        .font(.footnote.monospaced())
        .textSelection(.enabled)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
    .padding(14)
    .background(
      MobileTheme.cardBackground,
      in: RoundedRectangle(cornerRadius: MobileTheme.cornerRadiusControl)
    )
  }
}
