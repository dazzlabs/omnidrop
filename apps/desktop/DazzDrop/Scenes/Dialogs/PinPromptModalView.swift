import SwiftUI

/// Masked PIN entry modal used for both sending to a PIN-protected LocalSend receiver
/// and setting/updating the write-only local receive PIN.
struct PinPromptModalView: View {
  @ObservedObject var store: RuntimeStore
  @ObservedObject private var appLocale = AppLocale.shared
  let context: PinPromptContext

  @State private var pinText: String = ""
  @State private var isSubmitting: Bool = false
  @State private var localValidationError: String? = nil

  private var title: String {
    switch context.mode {
    case .submitDraft, .directSend:
      return LocaleKeys.pin.title.outbound.tr()
    case .configureReceivePin(let proto):
      return LocaleKeys.pin.title.configure.tr(proto.displayName)
    }
  }

  private var subtitle: String {
    switch context.mode {
    case .submitDraft, .directSend:
      let target = context.peerDisplayName ?? LocaleKeys.common.peerDevice.tr()
      return LocaleKeys.pin.subtitle.outbound.tr(target)
    case .configureReceivePin:
      return LocaleKeys.pin.subtitle.configure.tr()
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

      SecureField(LocaleKeys.pin.placeholder.tr(), text: $pinText)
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
        Button(LocaleKeys.common.cancel.tr()) {
          store.pinPromptContext = nil
        }
        .disabled(isSubmitting)

        Button(isSubmitting ? LocaleKeys.common.submitting.tr() : LocaleKeys.common.confirm.tr()) {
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
      localValidationError = LocaleKeys.pin.emptyError.tr()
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
