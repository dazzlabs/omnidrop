import SwiftUI

/// Hard-blocking security modal for `trust.key_mismatch` / `TRUST_KEY_MISMATCH`.
/// Non-dismissible by backdrop click; safe primary default keeps peer blocked;
/// explicit secondary reset requires checkbox acknowledgment.
struct KeyMismatchAlertView: View {
  @ObservedObject var store: RuntimeStore
  let mismatch: KeyMismatchInfo

  @State private var acknowledgeResetRisk: Bool = false
  @State private var isResetting: Bool = false

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      HStack(alignment: .top, spacing: 12) {
        ZStack {
          Circle()
            .fill(DesignTokens.statusDanger.opacity(0.16))
            .frame(width: 42, height: 42)
          Image(systemName: "exclamationmark.shield.fill")
            .font(.system(size: 20, weight: .bold))
            .foregroundColor(DesignTokens.statusDanger)
        }
        VStack(alignment: .leading, spacing: 4) {
          Text("设备身份密钥已变更，连接已自动中止")
            .font(.headline)
            .foregroundColor(DesignTokens.statusDanger)
          Text(
            "目标设备：\(mismatch.displayName ?? mismatch.deviceId)"
              + (mismatch.channel.map { " · \($0.displayName)" } ?? "")
          )
          .font(.caption)
          .foregroundColor(DesignTokens.inkPrimary)
        }
      }

      Text("该已信任设备出示的身份密钥与本地记录不一致。这可能是对方重装应用或重置身份所致，也存在局域网冒充风险。系统已自动拦截本次连接，不会自动降级或自动接收。")
        .font(.caption)
        .foregroundColor(DesignTokens.inkPrimary)

      HStack(alignment: .top, spacing: 10) {
        fingerprintCard(
          title: "本地已记录指纹", fingerprint: mismatch.pinnedFingerprint, isObserved: false)
        fingerprintCard(
          title: "当前对端出示指纹", fingerprint: mismatch.observedFingerprint, isObserved: true)
      }

      Divider()

      VStack(alignment: .leading, spacing: 10) {
        Button {
          store.keyMismatchAlert = nil
        } label: {
          Text("保持拦截并关闭")
            .frame(maxWidth: .infinity)
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.statusDanger)
        .controlSize(.large)

        Toggle(isOn: $acknowledgeResetRisk) {
          Text("我已线下核实对方确实重装应用或重置身份，并确认上方新指纹无误")
            .font(.caption)
            .foregroundColor(DesignTokens.inkMuted)
        }
        .toggleStyle(.checkbox)

        Button {
          isResetting = true
          Task {
            await store.resetKeyPinningAndTrust(mismatch)
            isResetting = false
          }
        } label: {
          Text(isResetting ? "正在更新密钥..." : "我已核实对端重装，更新密钥并重新信任")
            .frame(maxWidth: .infinity)
        }
        .disabled(!acknowledgeResetRisk || isResetting)
      }
    }
    .padding(22)
    .frame(width: 470)
    .background(DesignTokens.statusDangerTint, in: RoundedRectangle(cornerRadius: 14))
    .overlay(
      RoundedRectangle(cornerRadius: 14)
        .stroke(DesignTokens.statusDanger.opacity(0.45), lineWidth: 1.5)
    )
    .interactiveDismissDisabled(true)
  }

  private func fingerprintCard(title: String, fingerprint: String, isObserved: Bool) -> some View {
    VStack(alignment: .leading, spacing: 4) {
      Text(title)
        .font(.caption2.weight(.semibold))
        .foregroundColor(isObserved ? DesignTokens.statusDanger : DesignTokens.inkMuted)
      Text(fingerprint.isEmpty ? "无记录" : fingerprint)
        .font(.caption.monospaced())
        .foregroundColor(DesignTokens.inkPrimary)
        .textSelection(.enabled)
        .fixedSize(horizontal: false, vertical: true)
    }
    .padding(10)
    .frame(maxWidth: .infinity, alignment: .leading)
    .background(DesignTokens.surfacePaper, in: RoundedRectangle(cornerRadius: 8))
    .overlay(
      RoundedRectangle(cornerRadius: 8)
        .stroke(
          isObserved ? DesignTokens.statusDanger.opacity(0.4) : DesignTokens.borderSubtle,
          lineWidth: 1
        )
    )
  }
}
