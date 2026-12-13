import SwiftUI

/// Masked PIN entry modal used for both sending to a PIN-protected LocalSend receiver
/// and setting/updating the write-only local receive PIN.
struct PinPromptModalView: View {
  @ObservedObject var store: RuntimeStore
  let context: PinPromptContext

  @State private var pinText: String = ""
  @State private var isSubmitting: Bool = false
  @State private var localValidationError: String? = nil

  private var title: String {
    switch context.mode {
    case .submitDraft, .directSend:
      return "输入接收端 PIN 码"
    case .configureReceivePin(let proto):
      return "设置 \(proto.displayName) 接收 PIN 码"
    }
  }

  private var subtitle: String {
    switch context.mode {
    case .submitDraft, .directSend:
      let target = context.peerDisplayName ?? "对方设备"
      return "\(target) 开启了接收 PIN 码保护，请输入对方提供的 PIN 码后继续发送。"
    case .configureReceivePin:
      return "开启后，发送方需输入此 PIN 码才能向本机传输。PIN 码仅安全保存于系统凭据库，不会明文回显。"
    }
  }

  var body: some View {
    VStack(alignment: .leading, spacing: 14) {
      HStack(spacing: 10) {
        Image(systemName: "key.fill")
          .font(.title3)
          .foregroundColor(DesignTokens.brandPrimary)
        Text(title)
          .font(.headline)
          .foregroundColor(DesignTokens.inkPrimary)
      }

      Text(subtitle)
        .font(.caption)
        .foregroundColor(DesignTokens.inkMuted)

      SecureField("请输入 PIN 码", text: $pinText)
        .textFieldStyle(.roundedBorder)
        .onSubmit {
          submit()
        }

      if let err = localValidationError ?? context.errorHint {
        Text(err)
          .font(.caption)
          .foregroundColor(DesignTokens.statusDanger)
      }

      HStack {
        Spacer()
        Button("取消") {
          store.pinPromptContext = nil
        }
        .disabled(isSubmitting)

        Button(isSubmitting ? "提交中..." : "确认") {
          submit()
        }
        .buttonStyle(.borderedProminent)
        .tint(DesignTokens.brandPrimary)
        .disabled(isSubmitting || pinText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
      }
    }
    .padding(20)
    .frame(width: 360)
  }

  private func submit() {
    let trimmed = pinText.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !trimmed.isEmpty else {
      localValidationError = "PIN 码不能为空。"
      return
    }
    localValidationError = nil
    isSubmitting = true

    Task {
      switch context.mode {
      case .submitDraft(_, let targetDeviceId, let proto):
        if let device = store.devices.first(where: { $0.deviceId == targetDeviceId }) {
          let ok = await store.submitActiveDraft(
            toDevice: device,
            proto: proto,
            verificationPin: trimmed
          )
          if ok {
            store.pinPromptContext = nil
          }
        }
      case .directSend(let targetDeviceId, let proto, let items):
        if let device = store.devices.first(where: { $0.deviceId == targetDeviceId }) {
          let ok = await store.sendItems(
            items,
            toDevice: device,
            proto: proto,
            verificationPin: trimmed
          )
          if ok {
            store.pinPromptContext = nil
          }
        }
      case .configureReceivePin(let proto):
        let ok = await store.configureProtocolPin(proto: proto, requirePin: true, newPin: trimmed)
        if ok {
          store.pinPromptContext = nil
        }
      }
      isSubmitting = false
    }
  }
}
