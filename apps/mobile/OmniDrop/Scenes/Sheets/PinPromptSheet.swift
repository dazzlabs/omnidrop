import SwiftUI

/// Handles both outbound LocalSend PIN verification prompts and Settings write-only receive PIN setup.
enum PinPromptMode {
  case outboundTransfer(PendingPinRetryContext)
  case configureReceivePin(protocolKind: ProtocolKind, requirePin: Bool, pinConfigured: Bool)
}

struct PinPromptSheet: View {
  @ObservedObject var store: MobileRuntimeStore
  let mode: PinPromptMode
  @Environment(\.dismiss) private var dismiss

  @State private var pinInput = ""
  @State private var requirePinToggle: Bool
  @State private var localValidationMessage: String?
  @State private var isSubmitting = false

  init(store: MobileRuntimeStore, mode: PinPromptMode) {
    self.store = store
    self.mode = mode
    switch mode {
    case .outboundTransfer:
      self._requirePinToggle = State(initialValue: true)
    case .configureReceivePin(_, let requirePin, _):
      self._requirePinToggle = State(initialValue: requirePin)
    }
  }

  var body: some View {
    NavigationStack {
      Form {
        switch mode {
        case .outboundTransfer(let context):
          outboundFormContent(context)
        case .configureReceivePin(let protocolKind, _, let pinConfigured):
          configureFormContent(protocolKind: protocolKind, pinConfigured: pinConfigured)
        }
      }
      .navigationTitle(navigationTitle)
      .navigationBarTitleDisplayMode(.inline)
      .toolbar {
        ToolbarItem(placement: .cancellationAction) {
          Button("取消") {
            if case .outboundTransfer = mode {
              store.pendingPinRetry = nil
            }
            pinInput = ""
            dismiss()
          }
        }
        ToolbarItem(placement: .confirmationAction) {
          Button("确认") {
            Task { await handleSubmit() }
          }
          .disabled(isSubmitting || !canSubmit)
        }
      }
    }
  }

  private var navigationTitle: String {
    switch mode {
    case .outboundTransfer:
      return "输入接收验证码"
    case .configureReceivePin(let protocolKind, _, _):
      return "\(protocolKind.displayName) 接收 PIN"
    }
  }

  private var canSubmit: Bool {
    let trimmed = pinInput.trimmingCharacters(in: .whitespacesAndNewlines)
    switch mode {
    case .outboundTransfer:
      return !trimmed.isEmpty
    case .configureReceivePin(_, _, let pinConfigured):
      if requirePinToggle && !pinConfigured {
        return !trimmed.isEmpty
      }
      return true
    }
  }

  @ViewBuilder
  private func outboundFormContent(_ context: PendingPinRetryContext) -> some View {
    Section {
      HStack {
        Text("目标设备")
        Spacer()
        Text(context.peerDevice.displayName)
          .foregroundStyle(.secondary)
      }
      HStack {
        Text("传输协议")
        Spacer()
        MobileBadge(text: context.protocolKind.displayName)
      }
    }

    Section {
      SecureField("请输入对方设备显示的验证码", text: $pinInput)
        .textInputAutocapitalization(.never)
        .autocorrectionDisabled(true)
    } header: {
      Text("接收验证码")
    } footer: {
      if let err = context.errorMessage ?? localValidationMessage {
        Text(err)
          .foregroundStyle(MobileTheme.danger)
      } else {
        Text("对方已开启接收验证码保护，请输入后继续发送。客户端不会缓存明文验证码。")
      }
    }
  }

  @ViewBuilder
  private func configureFormContent(protocolKind: ProtocolKind, pinConfigured: Bool) -> some View {
    Section {
      Toggle("接收时需要 PIN 校验", isOn: $requirePinToggle)
        .tint(MobileTheme.primary)

      HStack {
        Text("当前 PIN 状态")
        Spacer()
        Text(pinConfigured ? "已设置" : "未设置")
          .foregroundStyle(pinConfigured ? MobileTheme.primaryDeep : .secondary)
      }
    }

    Section {
      SecureField(
        pinConfigured ? "输入新 PIN（留空保持当前 PIN）" : "请输入新的接收 PIN",
        text: $pinInput
      )
      .textInputAutocapitalization(.never)
      .autocorrectionDisabled(true)
    } header: {
      Text("设置接收 PIN")
    } footer: {
      if let localValidationMessage {
        Text(localValidationMessage)
          .foregroundStyle(MobileTheme.danger)
      } else {
        Text("PIN 将仅安全保存于系统凭据存储中，不会以明文形式展示或写入日志。")
      }
    }
  }

  private func handleSubmit() async {
    let trimmed = pinInput.trimmingCharacters(in: .whitespacesAndNewlines)
    localValidationMessage = nil

    switch mode {
    case .outboundTransfer(let context):
      guard !trimmed.isEmpty else {
        localValidationMessage = "请输入验证码"
        return
      }
      isSubmitting = true
      let ok = await store.sendItems(
        context.items,
        to: context.peerDevice,
        protocol: context.protocolKind,
        verificationPin: trimmed
      )
      pinInput = ""
      isSubmitting = false
      if ok {
        dismiss()
      }

    case .configureReceivePin(let protocolKind, _, let pinConfigured):
      if requirePinToggle && !pinConfigured && trimmed.isEmpty {
        localValidationMessage = "首次开启接收 PIN 校验时必须设置非空 PIN。"
        return
      }
      isSubmitting = true
      var params = SettingsUpdateParams()
      params.protocolConfigs = [
        ProtocolConfigUpdateInput(
          protocolKind: protocolKind,
          enabled: nil,
          requirePin: requirePinToggle,
          pin: trimmed.isEmpty ? nil : trimmed
        )
      ]
      let ok = await store.updateSettings(params)
      pinInput = ""
      isSubmitting = false
      if ok {
        store.showToast(title: "已更新 \(protocolKind.displayName) 接收 PIN 设置")
        dismiss()
      }
    }
  }
}
